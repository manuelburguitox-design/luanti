//! Definiciones de contenido: [`DrawType`], [`ContentDefinition`] y
//! [`ContentDefinitions`].
//!
//! La semántica sigue al motor C++ original (upstream `luanti-org/luanti`,
//! rama master): los drawtypes provienen de `src/nodedef.h` (enum
//! `NodeDrawType`, antes `ND_*`) y las propiedades de `ContentFeatures`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use lcore::NodeId;

use crate::error::{Error, Result};

/// Modo de dibujo de un contenido, como el enum `NodeDrawType` de Luanti
/// (antes `ND_*`; ver `src/nodedef.h` upstream).
///
/// Los nombres de las variantes siguen el contrato del proyecto
/// (`AGENTS.md`, sección 5) y cada documentación indica su equivalente
/// upstream: primero el nombre moderno `NDT_*` (enum actual de
/// `src/nodedef.h`) y entre paréntesis el nombre legacy `ND_*`.
///
/// La serialización con las cadenas de Luanti (`"solid"`, `"glasslike"`,
/// ...) queda pendiente para la fase de protocolo (fase 2 de `NOTES.md`);
/// por ahora serde usa los nombres de las variantes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
// Los nombres terminados en "like" replican los NDT_*_LIKE de Luanti.
#[allow(clippy::enum_variant_names)]
pub enum DrawType {
    /// Bloque sólido básico; `NDT_NORMAL` (antes `ND_SOLID`, `"solid"`).
    /// Variante por defecto.
    #[default]
    Solid,
    /// No se dibuja nada; `NDT_AIRLIKE` (antes `ND_AIRLIKE`, `"air_like"`).
    Air,
    /// Plano simple de una textura; el antiguo `ND_SIMPLE` (`"simple"`) de
    /// Minetest/Luanti clásico, sin equivalente directo en el enum moderno
    /// `NDT_*`. Se conserva por compatibilidad del contrato.
    Simple,
    /// Líquido estacionario; no dibuja caras hacia otro líquido del mismo
    /// tipo; `NDT_LIQUID` (antes `ND_FLUIDLIKE`, `"fluid"`).
    Fluid,
    /// Líquido en movimiento; `NDT_FLOWINGLIQUID` (antes `ND_FLOWING`,
    /// `"flowing"`).
    Flowing,
    /// Vidrio; no dibuja caras hacia otro vidrio; `NDT_GLASSLIKE` (antes
    /// `ND_GLASSLIKE`, `"glasslike"`).
    Glasslike,
    /// Hojas y similares; dibuja todas las caras sin excepción;
    /// `NDT_ALLFACES`.
    AllFaces,
    /// Plano perpendicular a una superficie (antorchas); `NDT_TORCHLIKE`.
    Torchlike,
    /// Plano paralelo a una superficie (letreros); `NDT_SIGNLIKE`.
    Signlike,
    /// Plantas en forma de "X" diagonal a los ejes; `NDT_PLANTLIKE`.
    Plantlike,
    /// Vallas que se conectan entre sí con barras horizontales;
    /// `NDT_FENCELIKE`.
    Fencelike,
    /// Rieles que eligen su textura de empalme según vecinos;
    /// `NDT_RAILLIKE`.
    Raillike,
    /// Estructura de varios cubos definidos por datos (nodeboxes);
    /// `NDT_NODEBOX`.
    Nodebox,
    /// Vidrio con marco conectado y líquido interno en `param2`;
    /// `NDT_GLASSLIKE_FRAMED`.
    GlasslikeFramed,
    /// Llama; caras ligeramente rotadas y solo en nodos vecinos;
    /// `NDT_FIRELIKE`.
    Firelike,
    /// Malluga estática definida por datos; `NDT_MESH`.
    Mesh,
    /// Planta enraizada (planta sobre sólido); `NDT_PLANTLIKE_ROOTED`.
    PlantlikeRooted,
}

impl DrawType {
    /// Nombre de cable (snake_case, estilo Luanti: `"solid"`,
    /// `"glasslike_framed"`...). Lo usa el sync de contenidos
    /// (`TOCLIENT_CONTENTS_SYNC`, ola A1) y los manifiestos de mods.
    #[must_use]
    pub const fn as_name(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Air => "air",
            Self::Simple => "simple",
            Self::Fluid => "fluid",
            Self::Flowing => "flowing",
            Self::Glasslike => "glasslike",
            Self::AllFaces => "allfaces",
            Self::Torchlike => "torchlike",
            Self::Signlike => "signlike",
            Self::Plantlike => "plantlike",
            Self::Fencelike => "fencelike",
            Self::Raillike => "raillike",
            Self::Nodebox => "nodebox",
            Self::GlasslikeFramed => "glasslike_framed",
            Self::Firelike => "firelike",
            Self::Mesh => "mesh",
            Self::PlantlikeRooted => "plantlike_rooted",
        }
    }

    /// Parsea desde su nombre de cable (case-insensitive; acepta también los
    /// nombres serde de variante `"Solid"`, `"GlasslikeFramed"`...).
    /// `None` si el nombre es desconocido.
    ///
    /// Orden de intento: (1) el nombre con las mayúsculas puestas en
    /// minúsculas (`"SOLID"`, `"Glasslike"`); (2) si falla, el nombre
    /// convertido de PascalCase a snake_case (`"GlasslikeFramed"` →
    /// `"glasslike_framed"`), que es como serde serializa las variantes.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::from_wire(name.to_ascii_lowercase().as_str())
            .or_else(|| Self::from_wire(&pascal_to_snake(name)))
    }

    /// Nombre de cable (snake_case, minúsculas) → variante.
    fn from_wire(wire: &str) -> Option<Self> {
        Some(match wire {
            "solid" => Self::Solid,
            "air" => Self::Air,
            "simple" => Self::Simple,
            "fluid" => Self::Fluid,
            "flowing" => Self::Flowing,
            "glasslike" => Self::Glasslike,
            "allfaces" => Self::AllFaces,
            "torchlike" => Self::Torchlike,
            "signlike" => Self::Signlike,
            "plantlike" => Self::Plantlike,
            "fencelike" => Self::Fencelike,
            "raillike" => Self::Raillike,
            "nodebox" => Self::Nodebox,
            "glasslike_framed" => Self::GlasslikeFramed,
            "firelike" => Self::Firelike,
            "mesh" => Self::Mesh,
            "plantlike_rooted" => Self::PlantlikeRooted,
            _ => return None,
        })
    }
}

/// Convierte un nombre serde de variante (PascalCase: `"GlasslikeFramed"`)
/// a snake_case (`"glasslike_framed"`): guion bajo delante de cada
/// mayúscula que no abre el nombre ni sigue a otra mayúscula.
fn pascal_to_snake(name: &str) -> String {
    let mut snake = String::with_capacity(name.len() + 4);
    let mut previous_upper = false;
    for ch in name.chars() {
        if ch.is_ascii_uppercase() {
            if !snake.is_empty() && !previous_upper {
                snake.push('_');
            }
            previous_upper = true;
            snake.extend(ch.to_lowercase());
        } else {
            previous_upper = false;
            snake.push(ch);
        }
    }
    snake
}

/// Definición de las propiedades de un contenido, subset del
/// `ContentFeatures` de Luanti (`src/nodedef.h` upstream).
///
/// Cubre las propiedades exigidas por el contrato (`AGENTS.md`, sección 5)
/// más [`ContentDefinition::light_source`]. El resto de `ContentFeatures`
/// (texturas, nodeboxes, sonido, propiedades de líquido, luces que
/// propagan, ...) queda pendiente para fases posteriores.
///
/// Nota: upstream no tiene un campo `solid` explícito — la solidez se deriva
/// de `walkable` y de las cajas de colisión —; se incluye aquí porque el
/// contrato lo pide.
// SIN `Eq`: la dureza es `f32` (ola A1) y `f32` no es `Eq` (NaN).
// `PartialEq` basta para las aserciones y comparaciones del código.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContentDefinition {
    /// Nombre interno del contenido (campo `name` de `ContentFeatures`),
    /// p. ej. `"stone"`. La cadena vacía significa "nodo sin definir".
    pub name: String,
    /// Descripción visible por el jugador (campo `description`).
    pub description: String,
    /// El contenido es sólido: bloquea el movimiento como pared o suelo.
    pub solid: bool,
    /// El jugador puede caminar sobre el contenido (campo `walkable`).
    pub walkable: bool,
    /// El jugador puede apuntar al contenido. En upstream es un enum
    /// `PointabilityType`; aquí se simplifica a `bool` (subset del
    /// contrato).
    pub pointable: bool,
    /// El contenido se puede cavar (campo `diggable`).
    pub diggable: bool,
    /// Cómo se dibuja el contenido (campo `drawtype`).
    pub drawtype: DrawType,
    /// Luz que emite el contenido, 0..=14 (campo `light_source`; el máximo
    /// de luz en Luanti es `LIGHT_MAX`).
    pub light_source: u8,
    /// Color plano del contenido (rgb cuantizado 0..=255): el sustituto v1 de
    /// las texturas (fase 7a, petición del propietario 2026-12-19: "colores,
    /// notó que no hay colores"). [`lmesh`] lo hornea en el color de vértice
    /// de cada cara; upstream el color vendría del texture pack
    /// (`ContentFeatures` no tiene color: vive en `tiledef`/atlas).
    /// Cuantizado a u8 (no f32) para conservar el `Eq` del struct y casar
    /// exacto con el layout de vértice de la GPU.
    pub color: [u8; 3],
    /// Segundos que tarda en romperse a mano (API de contenido, ola A1 de la
    /// directiva del propietario 2026-12-19). Subset documentado de la
    /// `hardness`/`groups.{crumbly,snappy,...}` de Luanti: un solo número
    /// (sin herramientas ni multiplicadores). Con `diggable = false` el
    /// contenido es irrompible independentemente de la dureza. El consumo
    /// (tiempo real de cavar con el raycast del frontend) llega con la ola
    /// de gameplay; de momento es dato de registro + cable.
    pub hardness: f32,
    /// Qué contenido suelta al romperse (ola A1): `None` = suelta el mismo
    /// contenido (default razonable); `Some(id)` = suelta ese contenido.
    /// Subset: el inventario de drops lo consume la ola de gameplay
    /// (eventos `on_dig` + inventarios); de momento es dato de registro +
    /// cable (los mods ya pueden declararlo).
    pub drops: Option<NodeId>,
}

/// Color por defecto de un contenido sin color propio: gris neutro
/// `[153, 153, 153]` (≈ 0.6 por canal, el mismo gris del `base_color` viejo
/// del renderizador: los contenidos no registrados conservan el aspecto
/// anterior).
pub const DEFAULT_COLOR: [u8; 3] = [153, 153, 153];

impl Default for ContentDefinition {
    /// Definición vacía: sin nombre ni descripción, banderas a `false`,
    /// [`DrawType::Solid`], sin luz, [`DEFAULT_COLOR`], dureza 1.0 s y sin
    /// drop declarado (suelta el mismo contenido).
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            solid: false,
            walkable: false,
            pointable: false,
            diggable: false,
            drawtype: DrawType::Solid,
            light_source: 0,
            color: DEFAULT_COLOR,
            hardness: DEFAULT_HARDNESS,
            drops: None,
        }
    }
}

/// Dureza por defecto de un contenido sin dureza propia: 1.0 segundo (una
/// referencia "piedra suave" para contenidos registrados a mano).
pub const DEFAULT_HARDNESS: f32 = 1.0;

impl ContentDefinition {
    /// Crea una definición con `name`, `description` y `drawtype`; el resto
    /// de los campos toma sus valores por defecto (`false` y 0).
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        drawtype: DrawType,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            drawtype,
            ..Self::default()
        }
    }
}

/// Registro de definiciones de contenido: `NodeId` → [`ContentDefinition`].
///
/// Hace el papel de `NodeDefManager`/`ContentFeatures` de Luanti en subset.
///
/// El contenido [`NodeId::IGNORE`] (0) no suele registrarse: los consumidores
/// deben tratarlo como caso especial (nodo desconocido o sin cargar) antes
/// de consultar el registro.
#[derive(Clone, Debug, Default)]
pub struct ContentDefinitions {
    definitions: HashMap<NodeId, ContentDefinition>,
}

impl ContentDefinitions {
    /// Registro vacío.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registra `definition` bajo `id`.
    ///
    /// # Errores
    ///
    /// Devuelve [`Error::DuplicateContent`] si `id` ya tenía una definición
    /// registrada; en ese caso el registro no se modifica.
    pub fn register(&mut self, id: NodeId, definition: ContentDefinition) -> Result<()> {
        if self.definitions.contains_key(&id) {
            return Err(Error::DuplicateContent(id));
        }
        self.definitions.insert(id, definition);
        Ok(())
    }

    /// Definición registrada bajo `id`.
    ///
    /// # Errores
    ///
    /// Devuelve [`Error::UnknownContent`] si `id` no está registrado.
    pub fn get(&self, id: NodeId) -> Result<&ContentDefinition> {
        self.definitions
            .get(&id)
            .ok_or_else(|| Error::UnknownContent(id.to_string()))
    }

    /// ¿Tiene `id` una definición registrada?
    pub fn contains(&self, id: NodeId) -> bool {
        self.definitions.contains_key(&id)
    }

    /// Cambia el color plano de un contenido ya registrado (Fase 17,
    /// materiales de mods: el `base_color` de un `MaterialDef` de
    /// `ltextures` aplicado por un mod pinta el contenido homónimo).
    ///
    /// Devuelve `true` si el color CAMBIÓ (el host re-malla los chunks
    /// cuando esto pasa); `false` si `id` no está registrado o el color ya
    /// era el mismo (evita re-mallados inútiles).
    pub fn set_color(&mut self, id: NodeId, color: [u8; 3]) -> bool {
        match self.definitions.get_mut(&id) {
            Some(definition) if definition.color != color => {
                definition.color = color;
                true
            }
            _ => false,
        }
    }

    /// Número de contenidos registrados.
    pub fn len(&self) -> usize {
        self.definitions.len()
    }

    /// ¿No hay ningún contenido registrado?
    pub fn is_empty(&self) -> bool {
        self.definitions.is_empty()
    }

    /// Todos los ids registrados, en orden arbitrario (el registro es un
    /// `HashMap`). Sirve para asignar ids nuevos (`max(ids) + 1`, ola A1 de
    /// contenido desde mods) sin exponer el mapa interno.
    pub fn ids(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.definitions.keys().copied()
    }

    /// Definición registrada bajo `name` (búsqueda lineal: los registros son
    /// del orden de decenas de entradas). `None` si ningún contenido tiene
    /// ese nombre. Lo usan el sync de contenidos al cliente (saltar
    /// duplicados por nombre) y la resolución de `drops` por nombre.
    pub fn find_by_name(&self, name: &str) -> Option<(NodeId, &ContentDefinition)> {
        self.definitions
            .iter()
            .find(|(_, definition)| definition.name == name)
            .map(|(id, definition)| (*id, definition))
    }

    /// Registro con algunos contenidos básicos de prueba (air, stone, dirt,
    /// water, glass y torch, con ids 1..=6).
    ///
    /// Son datos de ejemplo para pruebas y desarrollo; no forman parte de
    /// ningún juego. En un juego real los ids los asigna el registro de
    /// contenidos al registrar cada definición.
    pub fn with_test_contents() -> Self {
        let mut definitions = HashMap::new();
        definitions.insert(
            NodeId(1),
            ContentDefinition {
                walkable: true,
                ..ContentDefinition::new("air", "Air", DrawType::Air)
            },
        );
        definitions.insert(
            NodeId(2),
            ContentDefinition {
                solid: true,
                walkable: true,
                pointable: true,
                diggable: true,
                ..ContentDefinition::new("stone", "Stone", DrawType::Solid)
            },
        );
        definitions.insert(
            NodeId(3),
            ContentDefinition {
                solid: true,
                walkable: true,
                pointable: true,
                diggable: true,
                ..ContentDefinition::new("dirt", "Dirt", DrawType::Solid)
            },
        );
        definitions.insert(
            NodeId(4),
            ContentDefinition {
                walkable: true,
                pointable: true,
                ..ContentDefinition::new("water", "Water", DrawType::Fluid)
            },
        );
        definitions.insert(
            NodeId(5),
            ContentDefinition {
                solid: true,
                walkable: true,
                pointable: true,
                diggable: true,
                ..ContentDefinition::new("glass", "Glass", DrawType::Glasslike)
            },
        );
        definitions.insert(
            NodeId(6),
            ContentDefinition {
                pointable: true,
                diggable: true,
                light_source: 14,
                ..ContentDefinition::new("torch", "Torch", DrawType::Torchlike)
            },
        );
        Self { definitions }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_and_get() {
        let mut defs = ContentDefinitions::new();
        assert!(defs.is_empty());
        let stone = ContentDefinition {
            name: "stone".to_string(),
            description: "Stone".to_string(),
            solid: true,
            walkable: true,
            pointable: true,
            diggable: true,
            drawtype: DrawType::Solid,
            light_source: 0,
            color: DEFAULT_COLOR,
            hardness: DEFAULT_HARDNESS,
            drops: None,
        };
        defs.register(NodeId(2), stone.clone()).unwrap();
        assert_eq!(defs.get(NodeId(2)).unwrap(), &stone);
        assert!(defs.contains(NodeId(2)));
        assert!(!defs.contains(NodeId(3)));
        assert_eq!(defs.len(), 1);
    }

    #[test]
    fn ids_and_find_by_name_support_mod_registration() {
        // Ola A1 (registro de contenido desde mods): ids() para asignar
        // nuevos ids (max+1) y find_by_name para el sync al cliente
        // (duplicados por nombre) y la resolución de drops.
        let mut defs = ContentDefinitions::new();
        defs.register(
            NodeId(10),
            ContentDefinition::new("grass", "Grass", DrawType::Solid),
        )
        .unwrap();
        defs.register(
            NodeId(16),
            ContentDefinition {
                hardness: 2.5,
                drops: Some(NodeId(10)),
                ..ContentDefinition::new("mod:block", "Mod Block", DrawType::Solid)
            },
        )
        .unwrap();

        let mut ids: Vec<u16> = defs.ids().map(|id| id.0).collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![10, 16]);
        assert_eq!(defs.ids().map(|id| id.0).max(), Some(16));

        let (id, def) = defs.find_by_name("mod:block").unwrap();
        assert_eq!(id.0, 16);
        assert!((def.hardness - 2.5).abs() < 1e-6);
        assert_eq!(def.drops, Some(NodeId(10)));
        assert!(defs.find_by_name("nope").is_none());
    }

    #[test]
    fn register_duplicate_fails() {
        let mut defs = ContentDefinitions::new();
        let first = ContentDefinition::new("stone", "Stone", DrawType::Solid);
        defs.register(NodeId(2), first.clone()).unwrap();
        let second = ContentDefinition::new("granite", "Granite", DrawType::Solid);
        let err = defs.register(NodeId(2), second).unwrap_err();
        assert!(matches!(err, Error::DuplicateContent(id) if id == NodeId(2)));
        // El registro original queda intacto.
        assert_eq!(defs.get(NodeId(2)).unwrap().name, "stone");
        assert_eq!(defs.len(), 1);
    }

    #[test]
    fn get_unregistered_fails() {
        let defs = ContentDefinitions::new();
        match defs.get(NodeId(9)) {
            Err(Error::UnknownContent(msg)) => assert_eq!(msg, "9"),
            other => panic!("error inesperado: {other:?}"),
        }
        // Ignore (0) tampoco está registrado en un registro nuevo.
        assert!(matches!(
            defs.get(NodeId::IGNORE),
            Err(Error::UnknownContent(_))
        ));
    }

    #[test]
    fn test_contents_available() {
        let defs = ContentDefinitions::with_test_contents();
        assert!(!defs.is_empty());
        assert_eq!(defs.len(), 6);
        assert_eq!(defs.get(NodeId(1)).unwrap().drawtype, DrawType::Air);
        assert_eq!(defs.get(NodeId(2)).unwrap().name, "stone");
        assert_eq!(defs.get(NodeId(4)).unwrap().drawtype, DrawType::Fluid);
        assert!(!defs.get(NodeId(4)).unwrap().solid);
        assert_eq!(defs.get(NodeId(5)).unwrap().drawtype, DrawType::Glasslike);
        let torch = defs.get(NodeId(6)).unwrap();
        assert_eq!(torch.drawtype, DrawType::Torchlike);
        assert_eq!(torch.light_source, 14);
    }

    #[test]
    fn definition_default_and_new() {
        let def = ContentDefinition::default();
        assert_eq!(def.name, "");
        assert_eq!(def.description, "");
        assert!(!def.solid && !def.walkable && !def.pointable && !def.diggable);
        assert_eq!(def.drawtype, DrawType::Solid);
        assert_eq!(def.light_source, 0);

        let def = ContentDefinition::new("dirt", "Dirt", DrawType::Solid);
        assert_eq!(def.name, "dirt");
        assert_eq!(def.description, "Dirt");
        assert_eq!(def.drawtype, DrawType::Solid);
        assert!(!def.solid);
        assert_eq!(def.light_source, 0);
    }

    #[test]
    fn drawtype_default_is_solid() {
        assert_eq!(DrawType::default(), DrawType::Solid);
    }

    #[test]
    fn drawtype_from_name_accepts_wire_and_variant_names() {
        // Nombre de cable exacto.
        assert_eq!(DrawType::from_name("solid"), Some(DrawType::Solid));
        assert_eq!(
            DrawType::from_name("glasslike_framed"),
            Some(DrawType::GlasslikeFramed)
        );
        // Case-insensitive (nombres de cable en mayúsculas).
        assert_eq!(DrawType::from_name("SOLID"), Some(DrawType::Solid));
        assert_eq!(
            DrawType::from_name("GLASSLIKE_FRAMED"),
            Some(DrawType::GlasslikeFramed)
        );
        // Nombres serde de variante (PascalCase), incluido el plurapalabra
        // que exige la conversión a snake_case.
        assert_eq!(DrawType::from_name("Solid"), Some(DrawType::Solid));
        assert_eq!(DrawType::from_name("Glasslike"), Some(DrawType::Glasslike));
        assert_eq!(
            DrawType::from_name("GlasslikeFramed"),
            Some(DrawType::GlasslikeFramed)
        );
        assert_eq!(
            DrawType::from_name("PlantlikeRooted"),
            Some(DrawType::PlantlikeRooted)
        );
        // Desconocidos → None (el llamador degrada con warning).
        assert_eq!(DrawType::from_name(""), None);
        assert_eq!(DrawType::from_name("nope"), None);
        assert_eq!(DrawType::from_name("glasslike framed"), None);
    }

    #[test]
    fn drawtype_round_trip_through_as_name() {
        // Todos los variantes sobreviven al ida y vuelta cable→variante.
        for drawtype in [
            DrawType::Solid,
            DrawType::Air,
            DrawType::Simple,
            DrawType::Fluid,
            DrawType::Flowing,
            DrawType::Glasslike,
            DrawType::AllFaces,
            DrawType::Torchlike,
            DrawType::Signlike,
            DrawType::Plantlike,
            DrawType::Fencelike,
            DrawType::Raillike,
            DrawType::Nodebox,
            DrawType::GlasslikeFramed,
            DrawType::Firelike,
            DrawType::Mesh,
            DrawType::PlantlikeRooted,
        ] {
            assert_eq!(DrawType::from_name(drawtype.as_name()), Some(drawtype));
        }
    }
}
