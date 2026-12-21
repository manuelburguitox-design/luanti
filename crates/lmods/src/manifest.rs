//! Manifiestos de mods (`mod.toml`) y capacidades.
//!
//! Cada subdirectorio de mods contiene un `mod.toml` con el manifiesto:
//!
//! ```toml
//! name = "example"
//! title = "Mod de ejemplo"
//! description = "Demuestra la API de mods."
//! capabilities = ["node_read", "node_edit", "chat", "timers", "server_log"]
//! scripts = ["init.luau"]
//! ```
//!
//! Las rutas de `scripts` son relativas al directorio del mod y se validan
//! contra traversal (`..`, rutas absolutas) para que un manifiesto malicioso
//! no pueda hacer que el servidor lea archivos ajenos.
//!
//! Los scripts pueden ser de texto (`.luau`, ejecutados por
//! [`LuauRuntime`](crate::luau::LuauRuntime)) o binarios (`*.wasm`,
//! módulos WebAssembly ejecutados por [`WasmRuntime`](crate::wasm::WasmRuntime));
//! el registro clasifica cada archivo por su extensión
//! ([`ScriptSource`](crate::runtime::ScriptSource)).

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::Deserialize;

use crate::error::{Error, Result};

/// Filename del manifiesto dentro del directorio de un mod.
pub const MANIFEST_FILE: &str = "mod.toml";

/// Capacidad que un mod puede declarar en su manifiesto.
///
/// Un comando o consulta sin su capacidad se **deniega y se loguea**: el
/// runtime nunca deja que un mod ejecute órdenes fuera de lo que declaró.
/// En los manifiestos viaja como `snake_case` (round-trip con
/// [`Capability::as_str`] y [`FromStr`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Capability {
    /// Leer nodos del mundo (consultas como `GetNode`).
    NodeRead,
    /// Modificar nodos del mundo (comando `SetNode`).
    NodeEdit,
    /// Enviar mensajes de chat a los jugadores (comando `Chat`).
    Chat,
    /// Programar node timers (comando `ScheduleTimer`).
    Timers,
    /// Escribir en el log del servidor (comando `Log`).
    ServerLog,
    /// Manipular los inventarios de los jugadores (comandos
    /// `inventory_add`/`inventory_remove` y consulta `get_inventory` del
    /// puente de gameplay; lo consume `lserver`).
    Inventory,
    /// Solicitar el crafteo del grid de un jugador (comando `craft` del
    /// puente de gameplay; lo consume `lserver`).
    Craft,
    /// Recibir `on_generate` cuando se generate un bloque (ola A2b): puede
    /// encolar comandos `SetNode` para decorar el mundo. No otorga permisos
    /// nuevos por sí sola — las escrituras siguen exigiendo `NodeEdit`.
    Generation,
    /// Recibir `on_node_change` cuando un jugador coloca/cava un nodo
    /// (ola A2b): solo lectura del evento; escribir sigue exigiendo la
    /// capacidad correspondiente.
    NodeEvents,
    /// Control de la física de jugadores y entidades (ola A3): gravedad,
    /// salto, velocidad, vuelo y daño a través de los comandos `set_physics`
    /// / `damage_entity` / `set_entity_velocity`. Lo consume el host
    /// (`lserver`/`landroid`) contra el núcleo de `lphys`.
    Physics,
    /// Spawnear, teletransportar, dañar y eliminar entidades, y recibir sus
    /// eventos de IA (`on_entity_tick`, `on_damage`) (ola A3). Las entidades
    /// viven en el host (server-authoritative); el mod las nombra y las
    /// controla por comandos validados.
    Entities,
    /// **Peligrosa**: sustituir/comportamentalmente alterar el bucle de un
    /// subsistema del motor (paso de física, movimiento, IA, render). Requiere
    /// consentimiento explícito del usuario/servidor (ver
    /// [`Capability::is_dangerous`] y el gate de [`ModRegistry`](crate::ModRegistry)).
    /// La superficie profunda de hooks llega con las fases de motor (A3+);
    /// esta capacidad queda reservada y gated por consentimiento.
    EngineHooks,
    /// **Peligrosa**: suministrar shaders WGSL crudos al renderizador.
    /// Requiere consentimiento explícito (ver [`Capability::is_dangerous`]).
    /// La superficie de shaders (DSL curado → WGSL con consentimiento) llega
    /// con la capa avanzada 3; esta capacidad queda reservada y gated.
    RawShaders,
    /// **Peligrosa**: registrar y usar paquetes de texturas (ola A4, capa
    /// visual 2; activos externos, requiere consentimiento explícito).
    TexturePacks,
    /// **Peligrosa**: registrar y usar modelos 3D y animaciones (ola A4,
    /// capa visual 2; activos externos, requiere consentimiento explícito).
    Models,
    /// Crear y controlar emisores de partículas (ola A4, capa visual 2).
    Particles,
    /// Abrir y controlar formularios de UI / formspecs (ola A4, capa visual 2).
    Ui,
    /// Crear y controlar cámaras y secuencias cinemáticas (ola A4, capa visual 2).
    Camera,
    /// Leer/escribir metadatos de nodo (dueños, infotexts, inventarios
    /// serializados) y consultar el clima del mundo (Fase 13). Lo consumen
    /// `lserver` contra [`lmap::Map`] y el registro de metadatos de nodos.
    NodeMetadata,
}

impl Capability {
    /// Todas las capacidades en orden canónico.
    pub const ALL: [Capability; 19] = [
        Capability::NodeRead,
        Capability::NodeEdit,
        Capability::Chat,
        Capability::Timers,
        Capability::ServerLog,
        Capability::Inventory,
        Capability::Craft,
        Capability::Generation,
        Capability::NodeEvents,
        Capability::Physics,
        Capability::Entities,
        Capability::EngineHooks,
        Capability::RawShaders,
        Capability::TexturePacks,
        Capability::Models,
        Capability::Particles,
        Capability::Ui,
        Capability::Camera,
        Capability::NodeMetadata,
    ];

    /// Nombre en el cable (manifiestos TOML y errores), en `snake_case`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NodeRead => "node_read",
            Self::NodeEdit => "node_edit",
            Self::Chat => "chat",
            Self::Timers => "timers",
            Self::ServerLog => "server_log",
            Self::Inventory => "inventory",
            Self::Craft => "craft",
            Self::Generation => "generation",
            Self::NodeEvents => "node_events",
            Self::Physics => "physics",
            Self::Entities => "entities",
            Self::EngineHooks => "engine_hooks",
            Self::RawShaders => "raw_shaders",
            Self::TexturePacks => "texture_packs",
            Self::Models => "models",
            Self::Particles => "particles",
            Self::Ui => "ui",
            Self::Camera => "camera",
            Self::NodeMetadata => "node_metadata",
        }
    }

    /// Parsea desde su nombre en el cable; `Err` con el texto recibido.
    pub fn parse(s: &str) -> std::result::Result<Self, String> {
        match s {
            "node_read" => Ok(Self::NodeRead),
            "node_edit" => Ok(Self::NodeEdit),
            "chat" => Ok(Self::Chat),
            "timers" => Ok(Self::Timers),
            "server_log" => Ok(Self::ServerLog),
            "inventory" => Ok(Self::Inventory),
            "craft" => Ok(Self::Craft),
            "generation" => Ok(Self::Generation),
            "node_events" => Ok(Self::NodeEvents),
            "physics" => Ok(Self::Physics),
            "entities" => Ok(Self::Entities),
            "engine_hooks" => Ok(Self::EngineHooks),
            "raw_shaders" => Ok(Self::RawShaders),
            "texture_packs" => Ok(Self::TexturePacks),
            "models" => Ok(Self::Models),
            "particles" => Ok(Self::Particles),
            "ui" => Ok(Self::Ui),
            "camera" => Ok(Self::Camera),
            "node_metadata" => Ok(Self::NodeMetadata),
            other => Err(format!("unknown capability '{other}'")),
        }
    }

    /// ¿Es una capacidad **peligrosa** (requiere consentimiento explícito
    /// del usuario/servidor)?
    ///
    /// Las capacidades peligrosas dan a un mod control sustancial del motor
    /// más allá del gameplay (sustituir el bucle de un subsistema, inyectar
    /// shaders crudos). Un mod que las declara solo se carga si el host
    /// concedió consentimiento explícito (ver
    /// [`ModRegistry::set_dangerous_consent`](crate::ModRegistry::set_dangerous_consent)
    /// y [`Error::DangerousCapabilityDenied`](crate::error::Error::
    /// DangerousCapabilityDenied)); sin él, el registro rechaza el mod.
    ///
    ///
    /// `Physics` y `Entities` NO son peligrosas: son control de gameplay
    /// legítimo (física de jugadores/entidades) dentro de la jaula de
    /// comandos validados. Las capacidades de la capa visual 2 (Textures,
    /// Models) requieren consentimiento explícito por ser activos externos.
    #[must_use]
    pub const fn is_dangerous(self) -> bool {
        matches!(
            self,
            Self::EngineHooks | Self::RawShaders | Self::TexturePacks | Self::Models
        )
    }

    /// Las capacidades peligrosas, en orden canónico.
    pub const DANGEROUS: [Capability; 4] = [
        Capability::EngineHooks,
        Capability::RawShaders,
        Capability::TexturePacks,
        Capability::Models,
    ];
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Capability {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl serde::Serialize for Capability {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for Capability {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let s = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        Self::parse(&s).map_err(serde::de::Error::custom)
    }
}

/// Valida un nombre de mod (también usado como nombre de subdirectorio).
///
/// Reglas: no vacío, sin separadores de ruta (`/` o `\`), sin ser `.` o `..`.
/// Devuelve `Err` con el motivo para incluirlo en
/// [`Error::InvalidManifest`].
pub fn validate_name(name: &str) -> std::result::Result<(), String> {
    if name.is_empty() {
        return Err("name must not be empty".into());
    }
    if name == "." || name == ".." {
        return Err("name must not be '.' or '..'".into());
    }
    if name.contains('/') || name.contains('\\') {
        return Err("name must not contain path separators".into());
    }
    Ok(())
}

/// Valida una ruta de script relativa al directorio del mod.
///
/// Rechaza rutas absolutas, componentes `.`/`..`, backslashes y el directorio
/// actual; así un manifiesto no puede apuntar fuera de su directorio.
pub fn validate_script_path(path: &str) -> std::result::Result<(), String> {
    if path.is_empty() {
        return Err("script path must not be empty".into());
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return Err("script path must be relative".into());
    }
    if path.contains('\\') {
        return Err("script path must use '/' as separator".into());
    }
    for component in path.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(format!("unsafe script path '{path}'"));
        }
    }
    Ok(())
}

/// Valor por defecto de las banderas de un bloque "típico" (olido a piedra:
/// sólido, transitable, apuntlable y cavable).
fn default_true() -> bool {
    true
}

/// Dureza por defecto de un contenido de mod sin dureza declarada: 1.0
/// segundo (mismo valor que [`lmap`]'s default; lmods no depende de lmap,
/// el valor se replica aquí y se documenta).
fn default_hardness() -> f32 {
    1.0
}

/// Parsea un color hexadecimal de manifiesto: `"#rrggbb"`, `"rrggbb"` o
/// `"0xrrggbb"` (exactamente 6 dígitos hex). `None` si el formato no casa.
#[must_use]
pub fn parse_hex_color(s: &str) -> Option<[u8; 3]> {
    let s = s.strip_prefix('#').unwrap_or(s);
    let s = s.strip_prefix("0x").unwrap_or(s);
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 3];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Valida el nombre de un contenido declarado por un mod: no vacío, ≤ 64
/// caracteres, sin espacios ni caracteres de control. Se aceptan letras,
/// dígitos, `_`, `-` y `:` (nombres con namespace estilo `"default:wood"`).
fn validate_content_name(name: &str) -> std::result::Result<(), String> {
    if name.is_empty() {
        return Err("content name must not be empty".into());
    }
    if name.chars().count() > 64 {
        return Err("content name too long (> 64 chars)".into());
    }
    if name.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("content name must not contain whitespace or control chars".into());
    }
    Ok(())
}

/// Contenido declarado por un mod en `mod.toml` (API de contenido, ola A1 de
/// la directiva del propietario 2026-12-19): el host lo registra al arrancar
/// (ver `lserver`) y lo sincroniza a los clientes por cable
/// (`TOCLIENT_CONTENTS_SYNC`).
///
/// # Ejemplo (`mod.toml`)
///
/// ```toml
/// [contents.ruby]
/// description = "Bloque de gema roja"
/// color = "#e0344e"
/// hardness = 2.0
/// light_source = 3
/// # drops = "ruby"   # omitido = suelta el mismo contenido
/// # drawtype = "Solid"
/// ```
///
/// Banderas a `true` por defecto (bloque típico sólido/cable/apuntlable/
/// cavable); `hardness` 1.0 s; `color` gris por defecto si se omite. Subset
/// documentado: `sound` y la transparencia fina (opaque vs translucent)
/// llegan con sus subsistemas (audio / render de líquidos); `drawtype` acepta
/// los nombres de variante de `lmap::DrawType` ("Solid", "Air", "Fluid",
/// "Glasslike", ...).
#[derive(Clone, Debug, PartialEq, serde::Serialize, Deserialize)]
pub struct ContentSpec {
    /// Descripción legible (opcional; ≤ 256 caracteres).
    #[serde(default)]
    pub description: String,
    /// Color hex `"#rrggbb"` (admite `"rrggbb"` / `"0xrrggbb"`); omitido =
    /// gris neutro por defecto.
    #[serde(default)]
    pub color: Option<String>,
    /// El contenido es sólido (bloquea el movimiento).
    #[serde(default = "default_true")]
    pub solid: bool,
    /// El jugador puede caminar sobre el contenido.
    #[serde(default = "default_true")]
    pub walkable: bool,
    /// El jugador puede apuntar al contenido.
    #[serde(default = "default_true")]
    pub pointable: bool,
    /// El contenido se puede cavar.
    #[serde(default = "default_true")]
    pub diggable: bool,
    /// Segundos que tarda en romperse a mano (finito ≥ 0; con `diggable =
    /// false` es irrompible independentemente).
    #[serde(default = "default_hardness")]
    pub hardness: f32,
    /// Nombre del contenido que suelta al romperse; omitido = suelta el
    /// mismo contenido (el host lo resuelve por nombre al registrar).
    #[serde(default)]
    pub drops: Option<String>,
    /// Drawtype por nombre de variante de `lmap::DrawType` (omitido =
    /// "Solid"); lo parsea el host al registrar.
    #[serde(default)]
    pub drawtype: Option<String>,
    /// Luz emitida 0..=14 (`LIGHT_MAX`).
    #[serde(default)]
    pub light_source: u8,
}

impl ContentSpec {
    /// Color parseado (None = no declarado; el host aplica su default).
    #[must_use]
    pub fn parsed_color(&self) -> Option<[u8; 3]> {
        self.color.as_deref().and_then(parse_hex_color)
    }

    /// Valida las invariantes del spec (color hex, dureza finita ≥ 0, luz
    /// ≤ 14, descripción acotada, nombre de drop razonable).
    ///
    /// # Errors
    ///
    /// `Err` con el motivo (el manifiesto lo envuelve en
    /// [`Error::InvalidManifest`]).
    pub fn validate(&self) -> std::result::Result<(), String> {
        if self.description.chars().count() > 256 {
            return Err("description too long (> 256 chars)".into());
        }
        if let Some(color) = &self.color {
            if parse_hex_color(color).is_none() {
                return Err(format!("invalid hex color '{color}' (expected #rrggbb)"));
            }
        }
        if !self.hardness.is_finite() || self.hardness < 0.0 {
            return Err(format!(
                "hardness must be finite and >= 0 (got {})",
                self.hardness
            ));
        }
        if self.light_source > 14 {
            return Err(format!(
                "light_source {} > LIGHT_MAX (14)",
                self.light_source
            ));
        }
        if let Some(drops) = &self.drops {
            validate_content_name(drops)
                .map_err(|reason| format!("invalid drops name: {reason}"))?;
        }
        Ok(())
    }
}

/// Generación de mundo declarada por un mod en `mod.toml` (Fase 17).
///
/// Dos clases (campo `kind`):
///
/// * `"tree"`: árbol con tronco (`trunk`) y copa (`leaves`); `trunk_height`
///   y `canopy_radius` acotan la forma.
/// * `"decoration"`: un nodo suelto (`node`) sobre la superficie.
///
/// La aparición por chunk es probabilística (`chance` 0..=1) y está acotada
/// por chunk (`max_per_chunk`). El host (lserver/landroid) registra estas
/// defs en `lworldgen_mods::WorldGenSystem` al arrancar y las aplica por
/// chunk durante la generación, ANTES de iluminar/mallar.
///
/// # Ejemplo (`mod.toml`)
///
/// ```toml
/// [worldgen.oak]
/// kind = "tree"
/// trunk = "log"
/// leaves = "leaves"
/// trunk_height = 4
/// canopy_radius = 2
/// chance = 0.25
///
/// [worldgen.pebble]
/// kind = "decoration"
/// node = "stone"
/// chance = 0.5
/// max_per_chunk = 3
/// ```
#[derive(Clone, Debug, PartialEq, serde::Serialize, Deserialize)]
pub struct WorldGenSpec {
    /// Clase de generación: `"tree"` o `"decoration"` (default: `"tree"`).
    #[serde(default = "default_worldgen_kind")]
    pub kind: String,
    /// Nodo del tronco (solo `kind = "tree"`).
    #[serde(default)]
    pub trunk: String,
    /// Nodo de la copa (solo `kind = "tree"`).
    #[serde(default)]
    pub leaves: String,
    /// Altura del tronco en nodos (1..=16; solo `kind = "tree"`).
    #[serde(default = "default_trunk_height")]
    pub trunk_height: i16,
    /// Radio de la copa en nodos (0..=6; solo `kind = "tree"`).
    #[serde(default = "default_canopy_radius")]
    pub canopy_radius: i16,
    /// Nodo colocado (solo `kind = "decoration"`).
    #[serde(default)]
    pub node: String,
    /// Probabilidad de aparición por intento de chunk (finito 0..=1).
    #[serde(default = "default_chance")]
    pub chance: f32,
    /// Intentos/cantidad máxima por chunk (1..=64).
    #[serde(default = "default_max_per_chunk")]
    pub max_per_chunk: u32,
}

fn default_worldgen_kind() -> String {
    "tree".to_string()
}

fn default_trunk_height() -> i16 {
    4
}

fn default_canopy_radius() -> i16 {
    2
}

fn default_chance() -> f32 {
    1.0
}

fn default_max_per_chunk() -> u32 {
    1
}

impl Default for WorldGenSpec {
    /// Defaults del spec: `kind = "tree"`, tronco 4, copa 2, chance 1.0 y
    /// máximo 1 por chunk (los nodos quedan vacíos: `validate` exige los
    /// del kind declarado).
    fn default() -> Self {
        Self {
            kind: default_worldgen_kind(),
            trunk: String::new(),
            leaves: String::new(),
            trunk_height: default_trunk_height(),
            canopy_radius: default_canopy_radius(),
            node: String::new(),
            chance: default_chance(),
            max_per_chunk: default_max_per_chunk(),
        }
    }
}

impl WorldGenSpec {
    /// Valida las invariantes del spec de worldgen (kind conocido, nodos
    /// no vacíos según el kind, rangos numéricos finitos).
    ///
    /// # Errors
    ///
    /// `Err` con el motivo (el manifiesto lo envuelve en
    /// [`Error::InvalidManifest`]).
    pub fn validate(&self) -> std::result::Result<(), String> {
        match self.kind.as_str() {
            "tree" => {
                if self.trunk.trim().is_empty() {
                    return Err("tree worldgen needs a trunk node".into());
                }
                if self.leaves.trim().is_empty() {
                    return Err("tree worldgen needs a leaves node".into());
                }
                if !(1..=16).contains(&self.trunk_height) {
                    return Err(format!(
                        "trunk_height must be in 1..=16 (got {})",
                        self.trunk_height
                    ));
                }
                if !(0..=6).contains(&self.canopy_radius) {
                    return Err(format!(
                        "canopy_radius must be in 0..=6 (got {})",
                        self.canopy_radius
                    ));
                }
            }
            "decoration" => {
                if self.node.trim().is_empty() {
                    return Err("decoration worldgen needs a node".into());
                }
            }
            other => {
                return Err(format!(
                    "unknown worldgen kind '{other}' (expected 'tree' or 'decoration')"
                ));
            }
        }
        if !self.chance.is_finite() || !(0.0..=1.0).contains(&self.chance) {
            return Err(format!(
                "chance must be finite and in 0..=1 (got {})",
                self.chance
            ));
        }
        if !(1..=64).contains(&self.max_per_chunk) {
            return Err(format!(
                "max_per_chunk must be in 1..=64 (got {})",
                self.max_per_chunk
            ));
        }
        Ok(())
    }
}

/// Manifiesto de un mod, parseado desde `mod.toml`.
#[derive(Clone, Debug, PartialEq, serde::Serialize, Deserialize)]
pub struct ModManifest {
    /// Nombre del mod (identificador; también nombre del subdirectorio).
    pub name: String,
    /// Título legible para humanos (opcional, por defecto vacío).
    #[serde(default)]
    pub title: String,
    /// Descripción legible (opcional, por defecto vacía).
    #[serde(default)]
    pub description: String,
    /// Capacidades que el mod declara (opcional, por defecto ninguna).
    #[serde(default)]
    pub capabilities: Vec<Capability>,
    /// Rutas de scripts, relativas al directorio del mod (orden de carga).
    /// Archivos `*.wasm` son módulos binarios
    /// ([`ScriptSource::Wasm`](crate::runtime::ScriptSource::Wasm)); el
    /// resto debe ser texto UTF-8 válido
    /// ([`ScriptSource::Luau`](crate::runtime::ScriptSource::Luau)).
    pub scripts: Vec<String>,
    /// Contenido declarado por el mod (API de contenido, ola A1): nombre →
    /// spec. Vacío por defecto. El host lo registra al arrancar (orden
    /// determinista: `BTreeMap` = nombre ordenado) y lo sincroniza a los
    /// clientes. Subset v1: estático por sesión (cambiar el contenido
    /// requiere reiniciar; el registro dinámico en runtime llega en olas
    /// posteriores).
    #[serde(default)]
    pub contents: BTreeMap<String, ContentSpec>,
    /// Generación de mundo por mods (Fase 17): nombre → spec. Vacío por
    /// defecto. El host lo registra al arrancar (orden determinista:
    /// `BTreeMap` = nombre) y lo aplica por chunk durante la generación,
    /// ANTES de iluminar/mallar (mismo contrato que `on_generate`).
    #[serde(default)]
    pub worldgen: BTreeMap<String, WorldGenSpec>,
}

impl ModManifest {
    /// Parsea y valida un manifiesto desde texto TOML.
    ///
    /// # Errors
    ///
    /// [`Error::Toml`] si el TOML es inválido; [`Error::InvalidManifest`] si
    /// la sintaxis es correcta pero el manifiesto viola las invariantes
    /// (nombre vacío, capacidad desconocida, ruta de script insegura,
    /// scripts duplicados).
    pub fn from_toml(toml: &str) -> Result<Self> {
        let manifest: Self = toml::from_str(toml)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Valida las invariantes del manifiesto.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidManifest`] con el motivo concreto.
    pub fn validate(&self) -> Result<()> {
        validate_name(&self.name).map_err(|reason| Error::InvalidManifest {
            name: self.name.clone(),
            reason,
        })?;

        let mut seen_scripts = std::collections::HashSet::new();
        for script in &self.scripts {
            validate_script_path(script).map_err(|reason| Error::InvalidManifest {
                name: self.name.clone(),
                reason,
            })?;
            if !seen_scripts.insert(script.as_str()) {
                return Err(Error::InvalidManifest {
                    name: self.name.clone(),
                    reason: format!("duplicate script '{script}'"),
                });
            }
        }

        // Contenido declarado (ola A1): nombre + spec válidos.
        for (content_name, spec) in &self.contents {
            validate_content_name(content_name).map_err(|reason| Error::InvalidManifest {
                name: self.name.clone(),
                reason: format!("contents '{content_name}': {reason}"),
            })?;
            spec.validate().map_err(|reason| Error::InvalidManifest {
                name: self.name.clone(),
                reason: format!("contents '{content_name}': {reason}"),
            })?;
        }
        // Worldgen por mods (Fase 17): nombre + spec válidos.
        for (gen_name, spec) in &self.worldgen {
            validate_content_name(gen_name).map_err(|reason| Error::InvalidManifest {
                name: self.name.clone(),
                reason: format!("worldgen '{gen_name}': {reason}"),
            })?;
            spec.validate().map_err(|reason| Error::InvalidManifest {
                name: self.name.clone(),
                reason: format!("worldgen '{gen_name}': {reason}"),
            })?;
        }
        Ok(())
    }

    /// Indica si el manifiesto declara una capacidad.
    pub fn has_capability(&self, capability: Capability) -> bool {
        self.capabilities.contains(&capability)
    }

    /// Serializa el manifiesto de vuelta a TOML (round-trip).
    ///
    /// # Errors
    ///
    /// [`Error::Toml`] si la serialización falla (prácticamente imposible
    /// para este tipo plano, pero la API no panifica).
    pub fn to_toml(&self) -> Result<String> {
        toml::to_string_pretty(self).map_err(Error::TomlSerialize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"
name = "example"
title = "Mod de ejemplo"
description = "Demuestra la API."
capabilities = ["node_read", "chat"]
scripts = ["init.luau", "helpers/utils.luau"]
"#;

    #[test]
    fn parse_valid_manifest() {
        let m = ModManifest::from_toml(VALID).expect("valid manifest");
        assert_eq!(m.name, "example");
        assert_eq!(m.title, "Mod de ejemplo");
        assert_eq!(m.description, "Demuestra la API.");
        assert_eq!(m.capabilities, vec![Capability::NodeRead, Capability::Chat]);
        assert_eq!(m.scripts, vec!["init.luau", "helpers/utils.luau"]);
        assert!(m.has_capability(Capability::NodeRead));
        assert!(!m.has_capability(Capability::NodeEdit));
    }

    #[test]
    fn optional_fields_default() {
        let m = ModManifest::from_toml("name = \"minimal\"\nscripts = []").expect("minimal");
        assert_eq!(m.title, "");
        assert_eq!(m.description, "");
        assert!(m.capabilities.is_empty());
        assert!(m.scripts.is_empty());
        // Ola A1: sin [contents.*] el mapa queda vacío.
        assert!(m.contents.is_empty());
    }

    #[test]
    fn manifest_with_contents_parses_with_block_defaults() {
        let toml = r##"
name = "gems"
scripts = []

[contents.ruby]
description = "Bloque de gema roja"
color = "#e0344e"
hardness = 2.0
light_source = 3
"##;
        let m = ModManifest::from_toml(toml).expect("manifest with contents");
        assert_eq!(m.contents.len(), 1);
        let ruby = &m.contents["ruby"];
        assert_eq!(ruby.description, "Bloque de gema roja");
        assert_eq!(ruby.parsed_color(), Some([0xe0, 0x34, 0x4e]));
        assert!((ruby.hardness - 2.0).abs() < 1e-6);
        assert_eq!(ruby.light_source, 3);
        // Banderas de bloque típico por defecto.
        assert!(ruby.solid && ruby.walkable && ruby.pointable && ruby.diggable);
        assert_eq!(ruby.drops, None);
        assert_eq!(ruby.drawtype, None);
    }

    #[test]
    fn parse_hex_color_accepts_documented_forms() {
        assert_eq!(parse_hex_color("#e0344e"), Some([0xe0, 0x34, 0x4e]));
        assert_eq!(parse_hex_color("e0344e"), Some([0xe0, 0x34, 0x4e]));
        assert_eq!(parse_hex_color("0xe0344e"), Some([0xe0, 0x34, 0x4e]));
        assert_eq!(parse_hex_color("#000000"), Some([0, 0, 0]));
        assert_eq!(parse_hex_color("#ffffff"), Some([255, 255, 255]));
        // Formatos inválidos.
        assert_eq!(parse_hex_color("#e0344"), None); // 5 dígitos
        assert_eq!(parse_hex_color("#e0344ee"), None); // 7 dígitos
        assert_eq!(parse_hex_color("#e034gg"), None); // no hex
        assert_eq!(parse_hex_color("e0344e "), None); // espacio
        assert_eq!(parse_hex_color(""), None);
    }

    #[test]
    fn invalid_contents_are_rejected() {
        // Color hex inválido.
        let bad_color = r##"
name = "gems"
scripts = []
[contents.ruby]
color = "#zzzzzz"
"##;
        assert!(ModManifest::from_toml(bad_color).is_err());

        // Dureza negativa.
        let bad_hardness = r#"
name = "gems"
scripts = []
[contents.ruby]
hardness = -1.0
"#;
        assert!(ModManifest::from_toml(bad_hardness).is_err());

        // Luz por encima de LIGHT_MAX.
        let bad_light = r#"
name = "gems"
scripts = []
[contents.ruby]
light_source = 15
"#;
        assert!(ModManifest::from_toml(bad_light).is_err());

        // Nombre de contenido con espacios.
        let bad_name = r##"
name = "gems"
scripts = []
[contents."bad name"]
color = "#ffffff"
"##;
        assert!(ModManifest::from_toml(bad_name).is_err());

        // Drop con nombre inválido.
        let bad_drops = r#"
name = "gems"
scripts = []
[contents.ruby]
drops = "bad drops"
"#;
        assert!(ModManifest::from_toml(bad_drops).is_err());
    }

    #[test]
    fn valid_contents_with_drawtype_and_drops_round_trip() {
        let toml = r##"
name = "gems"
scripts = []

[contents.glass_block]
color = "#aaddff"
solid = false
diggable = true
drops = "glass_block"
drawtype = "Glasslike"
hardness = 0.3
"##;
        let m = ModManifest::from_toml(toml).expect("valid");
        let spec = &m.contents["glass_block"];
        assert!(!spec.solid);
        assert_eq!(spec.drawtype.as_deref(), Some("Glasslike"));
        assert_eq!(spec.drops.as_deref(), Some("glass_block"));
        // Round-trip TOML (el manifiesto se re-serializa sin perder contenido).
        let back = ModManifest::from_toml(&m.to_toml().expect("to_toml")).expect("round trip");
        assert_eq!(back, m);
    }

    #[test]
    fn missing_name_is_invalid() {
        let err = ModManifest::from_toml("scripts = []").expect_err("missing name");
        assert!(matches!(err, Error::Toml(_)));
    }

    #[test]
    fn empty_name_is_invalid() {
        let err = ModManifest::from_toml("name = \"\"\nscripts = []").expect_err("empty name");
        assert!(matches!(err, Error::InvalidManifest { .. }));
    }

    #[test]
    fn unknown_capability_is_rejected() {
        let err = ModManifest::from_toml("name = \"x\"\ncapabilities = [\"fly\"]\nscripts = []")
            .expect_err("unknown capability");
        match err {
            Error::Toml(e) => assert!(e.to_string().contains("fly")),
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn absolute_script_path_is_rejected() {
        let err = ModManifest::from_toml("name = \"x\"\nscripts = [\"/etc/passwd\"]")
            .expect_err("absolute path");
        assert!(matches!(err, Error::InvalidManifest { .. }));
    }

    #[test]
    fn traversal_script_path_is_rejected() {
        for path in [
            "../evil.luau",
            "a/../../evil.luau",
            "./init.luau",
            "a//b.luau",
        ] {
            let toml = format!("name = \"x\"\nscripts = [\"{path}\"]");
            let err = ModManifest::from_toml(&toml).expect_err("traversal");
            assert!(matches!(err, Error::InvalidManifest { .. }), "{path}");
        }
    }

    #[test]
    fn duplicate_scripts_are_rejected() {
        let err = ModManifest::from_toml("name = \"x\"\nscripts = [\"a.luau\", \"a.luau\"]")
            .expect_err("duplicate");
        assert!(matches!(err, Error::InvalidManifest { .. }));
    }

    #[test]
    fn capability_round_trip() {
        for capability in Capability::ALL {
            let text = capability.as_str();
            assert_eq!(Capability::parse(text).expect("parse"), capability);
            assert_eq!(capability.to_string(), text);
            assert_eq!(text.parse::<Capability>().expect("from_str"), capability);
        }
    }

    #[test]
    fn manifest_toml_round_trip() {
        let m = ModManifest::from_toml(VALID).expect("valid");
        let text = m.to_toml().expect("serialize");
        let back = ModManifest::from_toml(&text).expect("re-parse");
        assert_eq!(back, m);
    }

    #[test]
    fn worldgen_specs_parse_with_defaults() {
        // Fase 17: sección [worldgen] del manifiesto (tree + decoration).
        let m = ModManifest::from_toml(
            r##"
name = "trees"
scripts = []

[worldgen.oak]
kind = "tree"
trunk = "log"
leaves = "leaves"
trunk_height = 5
canopy_radius = 2
chance = 0.25

[worldgen.pebble]
kind = "decoration"
node = "stone"
chance = 0.5
max_per_chunk = 3
"##,
        )
        .expect("manifiesto con worldgen");
        assert_eq!(m.worldgen.len(), 2);
        let oak = &m.worldgen["oak"];
        assert_eq!(oak.kind, "tree");
        assert_eq!(oak.trunk_height, 5);
        assert_eq!(oak.canopy_radius, 2);
        assert!((oak.chance - 0.25).abs() < 1e-6);
        let pebble = &m.worldgen["pebble"];
        assert_eq!(pebble.kind, "decoration");
        assert_eq!(pebble.node, "stone");
        assert_eq!(pebble.max_per_chunk, 3);
        // Defaults del spec (kind/height/radius/chance/max).
        let d = WorldGenSpec::default();
        assert_eq!(d.kind, "tree");
        assert_eq!(d.trunk_height, 4);
        assert_eq!(d.canopy_radius, 2);
        assert_eq!(d.max_per_chunk, 1);
    }

    #[test]
    fn invalid_worldgen_specs_are_rejected() {
        // kind desconocido.
        assert!(ModManifest::from_toml(
            r##"
name = "bad"
scripts = []

[worldgen.x]
kind = "lava"
"##,
        )
        .is_err());
        // tree sin tronco.
        assert!(ModManifest::from_toml(
            r##"
name = "bad"
scripts = []

[worldgen.x]
kind = "tree"
leaves = "leaves"
"##,
        )
        .is_err());
        // decoration sin nodo.
        assert!(ModManifest::from_toml(
            r##"
name = "bad"
scripts = []

[worldgen.x]
kind = "decoration"
"##,
        )
        .is_err());
        // chance fuera de rango.
        assert!(ModManifest::from_toml(
            r##"
name = "bad"
scripts = []

[worldgen.x]
kind = "decoration"
node = "stone"
chance = 1.5
"##,
        )
        .is_err());
    }

    #[test]
    fn name_validation_rejects_separators() {
        assert!(validate_name("ok-name_1").is_ok());
        assert!(validate_name("").is_err());
        assert!(validate_name(".").is_err());
        assert!(validate_name("..").is_err());
        assert!(validate_name("a/b").is_err());
        assert!(validate_name("a\\b").is_err());
    }
}
