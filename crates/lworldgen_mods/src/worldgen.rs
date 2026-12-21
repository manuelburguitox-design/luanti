//! Definiciones de generación de mundo por mod y sistema de registro.
//!
//! Los mods pueden registrar biomas, decoraciones, árboles, minerales y
//! reglas de generación que se aplican durante la generación de chunks.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Tipo de generación de mundo: determina el comportamiento.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WorldGenType {
    /// Bioma: región climática con superficie, vegetación y temperatura.
    Biome,
    /// Decoración: elementos decorativos (rocas, flores, hongos).
    Decoration,
    /// Árbol: tronco + copa que se genera en posiciones específicas.
    Tree,
    /// Mineral: vetas de mineral que se generan bajo tierra.
    Ore,
    /// Estructura: edificio o ruina que se genera completo.
    Structure,
}

/// Definición de un elemento de generación de mundo.
///
/// No deriva Eq porque contiene f32 (chance), que no implementa Eq.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorldGenDef {
    /// Tipo de generación.
    pub gen_type: WorldGenType,
    /// Nombre único del elemento.
    pub name: String,
    /// Parámetros específicos del tipo (serializados como JSON o similar).
    pub params: serde_json::Value,
    /// Probabilidad de aparición (0.0 = nunca, 1.0 = siempre).
    pub chance: f32,
    /// Cantidad máxima por chunk.
    pub max_per_chunk: u32,
    /// Altura mínima donde puede aparecer.
    pub min_height: i16,
    /// Altura máxima donde puede aparecer.
    pub max_height: i16,
    /// Biomas donde puede aparecer (vacío = todos).
    pub biomes: Vec<String>,
}

impl Default for WorldGenDef {
    fn default() -> Self {
        Self {
            gen_type: WorldGenType::Biome,
            name: String::new(),
            params: serde_json::Value::Null,
            chance: 1.0,
            max_per_chunk: 1,
            min_height: 0,
            max_height: 255,
            biomes: Vec::new(),
        }
    }
}

impl WorldGenDef {
    /// Crea una definición de generación con tipo y nombre.
    #[must_use]
    pub fn new(gen_type: WorldGenType, name: String) -> Self {
        Self {
            gen_type,
            name,
            ..Default::default()
        }
    }

    /// ¿Es un bioma?
    #[must_use]
    pub fn is_biome(&self) -> bool {
        self.gen_type == WorldGenType::Biome
    }

    /// ¿Es una decoración?
    #[must_use]
    pub fn is_decoration(&self) -> bool {
        self.gen_type == WorldGenType::Decoration
    }

    /// ¿Es un árbol?
    #[must_use]
    pub fn is_tree(&self) -> bool {
        self.gen_type == WorldGenType::Tree
    }

    /// ¿Es un mineral?
    #[must_use]
    pub fn is_ore(&self) -> bool {
        self.gen_type == WorldGenType::Ore
    }

    /// ¿Es una estructura?
    #[must_use]
    pub fn is_structure(&self) -> bool {
        self.gen_type == WorldGenType::Structure
    }
}

/// Definición de bioma: región climática con superficie y vegetación.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BiomeDef {
    /// Nombre del bioma.
    pub name: String,
    /// Temperatura (0.0 = frío, 1.0 = caliente).
    pub temperature: f32,
    /// Humedad (0.0 = árido, 1.0 = húmedo).
    pub humidity: f32,
    /// Nodo de superficie por defecto.
    pub surface_node: String,
    /// Nodo de subsuelo por defecto.
    pub sub_node: String,
    /// Nodo de lecho rocoso.
    pub bedrock_node: String,
    /// Altura media de superficie.
    pub surface_height: i16,
    /// Variación de altura.
    pub height_variation: i16,
}

impl Default for BiomeDef {
    fn default() -> Self {
        Self {
            name: String::new(),
            temperature: 0.5,
            humidity: 0.5,
            surface_node: "default:dirt".into(),
            sub_node: "default:dirt".into(),
            bedrock_node: "default:stone".into(),
            surface_height: 1,
            height_variation: 2,
        }
    }
}

/// Definición de decoración: elemento decorativo (roca, flor, hongo).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecorationDef {
    /// Nombre de la decoración.
    pub name: String,
    /// Nodo que se coloca.
    pub node: String,
    /// Probabilidad de aparición por chunk.
    pub chance: f32,
    /// Cantidad máxima por chunk.
    pub max_per_chunk: u32,
}

/// Definición de árbol: tronco + copa.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TreeDef {
    /// Nombre del árbol.
    pub name: String,
    /// Nodo del tronco.
    pub trunk_node: String,
    /// Nodo de las hojas.
    pub leaves_node: String,
    /// Altura del tronco.
    pub trunk_height: i16,
    /// Radio de la copa.
    pub canopy_radius: i16,
    /// Probabilidad de aparición por chunk.
    pub chance: f32,
}

/// Sistema de generación de mundo por mod: gestiona el registro y la
/// aplicación de generadores de mundo definidos por mods.
#[derive(Clone, Debug, Default)]
pub struct WorldGenSystem {
    /// Definiciones registradas por nombre.
    defs: std::collections::HashMap<String, WorldGenDef>,
    /// Biomas registrados.
    biomes: std::collections::HashMap<String, BiomeDef>,
    /// Decoraciones registradas.
    decorations: std::collections::HashMap<String, DecorationDef>,
    /// Árboles registrados.
    trees: std::collections::HashMap<String, TreeDef>,
}

impl WorldGenSystem {
    /// Sistema vacío sin definiciones registradas.
    #[must_use]
    pub fn new() -> Self {
        Self {
            defs: std::collections::HashMap::new(),
            biomes: std::collections::HashMap::new(),
            decorations: std::collections::HashMap::new(),
            trees: std::collections::HashMap::new(),
        }
    }

    /// Registra una definición de generación de mundo.
    pub fn register_def(&mut self, def: WorldGenDef) {
        self.defs.insert(def.name.clone(), def);
    }

    /// Registra un bioma.
    pub fn register_biome(&mut self, biome: BiomeDef) {
        self.biomes.insert(biome.name.clone(), biome);
    }

    /// Registra una decoración.
    pub fn register_decoration(&mut self, dec: DecorationDef) {
        self.decorations.insert(dec.name.clone(), dec);
    }

    /// Registra un árbol.
    pub fn register_tree(&mut self, tree: TreeDef) {
        self.trees.insert(tree.name.clone(), tree);
    }

    /// Devuelve la definición de generación por nombre.
    #[must_use]
    pub fn get_def(&self, name: &str) -> Option<&WorldGenDef> {
        self.defs.get(name)
    }

    /// Devuelve el bioma por nombre.
    #[must_use]
    pub fn get_biome(&self, name: &str) -> Option<&BiomeDef> {
        self.biomes.get(name)
    }

    /// Devuelve la decoración por nombre.
    #[must_use]
    pub fn get_decoration(&self, name: &str) -> Option<&DecorationDef> {
        self.decorations.get(name)
    }

    /// Devuelve el árbol por nombre.
    #[must_use]
    pub fn get_tree(&self, name: &str) -> Option<&TreeDef> {
        self.trees.get(name)
    }

    /// Devuelve todas las definiciones registradas.
    #[must_use]
    pub fn all_defs(&self) -> Vec<&WorldGenDef> {
        self.defs.values().collect()
    }

    /// Devuelve todos los biomas registrados.
    #[must_use]
    pub fn all_biomes(&self) -> Vec<&BiomeDef> {
        self.biomes.values().collect()
    }

    /// Devuelve todas las decoraciones registradas (Fase 17, cableado al
    /// runtime: el host las aplica por chunk en orden determinista —
    /// ordenado por nombre— tras ordenar la salida).
    #[must_use]
    pub fn all_decorations(&self) -> Vec<&DecorationDef> {
        let mut out: Vec<&DecorationDef> = self.decorations.values().collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// Devuelve todos los árboles registrados (Fase 17, cableado al
    /// runtime: el host los aplica por chunk en orden determinista —
    /// ordenado por nombre— tras ordenar la salida).
    #[must_use]
    pub fn all_trees(&self) -> Vec<&TreeDef> {
        let mut out: Vec<&TreeDef> = self.trees.values().collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// Número de elementos registrados.
    #[must_use]
    pub fn len(&self) -> usize {
        self.defs.len()
    }

    /// ¿Está vacío el sistema?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.defs.is_empty()
    }
}

/// Errores del sistema de generación de mundo por mod.
#[derive(Debug, Error)]
pub enum WorldGenModsError {
    /// El nombre del elemento está vacío.
    #[error("generation name must not be empty")]
    EmptyName,
    /// El elemento ya está registrado.
    #[error("generation '{0}' already registered")]
    DuplicateName(String),
    /// El elemento no existe.
    #[error("generation '{0}' not found")]
    NotFound(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_gen_def_defaults() {
        let def = WorldGenDef::new(WorldGenType::Biome, "test_biome".into());
        assert_eq!(def.gen_type, WorldGenType::Biome);
        assert_eq!(def.name, "test_biome");
        assert!((def.chance - 1.0).abs() < f32::EPSILON);
        assert_eq!(def.min_height, 0);
        assert_eq!(def.max_height, 255);
    }

    #[test]
    fn world_gen_system_register_and_get() {
        let mut system = WorldGenSystem::new();
        system.register_def(WorldGenDef::new(WorldGenType::Biome, "desert".into()));
        system.register_def(WorldGenDef::new(WorldGenType::Tree, "oak".into()));

        assert_eq!(system.len(), 2);
        assert!(system.get_def("desert").is_some());
        assert!(system.get_def("oak").is_some());
        assert!(system.get_def("nonexistent").is_none());
    }

    #[test]
    fn biome_def_creation() {
        let biome = BiomeDef {
            name: "desert".into(),
            temperature: 0.9,
            humidity: 0.1,
            surface_node: "default:sand".into(),
            sub_node: "default:sand".into(),
            bedrock_node: "default:sandstone".into(),
            surface_height: 1,
            height_variation: 1,
        };
        assert_eq!(biome.name, "desert");
        assert!((biome.temperature - 0.9).abs() < f32::EPSILON);
        assert!((biome.humidity - 0.1).abs() < f32::EPSILON);
    }

    #[test]
    fn tree_def_creation() {
        let tree = TreeDef {
            name: "oak".into(),
            trunk_node: "default:tree".into(),
            leaves_node: "default:leaves".into(),
            trunk_height: 5,
            canopy_radius: 3,
            chance: 0.5,
        };
        assert_eq!(tree.name, "oak");
        assert_eq!(tree.trunk_height, 5);
        assert_eq!(tree.canopy_radius, 3);
        assert!((tree.chance - 0.5).abs() < f32::EPSILON);
    }
}
